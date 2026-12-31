//! Runs a command and compares what it says and writes with the known answers in tests/known. The first of these are those of the Python version that this program replaced.
//! After a wanted change: ROM2RUST_SAVE=1 cargo test writes them again, and `git diff rust/tests/known` shows what became different.
#![allow(dead_code)]
pub mod roms;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

#[derive(PartialEq, Debug)]
pub struct Said {
    pub code: u32,
    pub out: String,
    pub err: String,
}

pub type Env<'a> = &'a [(&'a str, &'a OsStr)];

/// The folder of the repository.
pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

pub fn exe() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rom2rust"))
}

fn said(mut c: Command, args: &[&OsStr], env: Env) -> Said {
    let done = c.args(args).envs(env.iter().copied()).stdin(Stdio::null()).output().unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap().replace("\r\n", "\n");
    Said { code: done.status.code().unwrap() as u32, out: text(done.stdout), err: text(done.stderr) }
}

pub fn rust(args: &[&OsStr], env: Env) -> Said {
    said(exe(), args, env)
}

/// What it says is a known answer.
pub fn same(args: &[&OsStr], env: Env) -> Said {
    let said = rust(args, env);
    let words: Vec<String> = args.iter().map(|x| steady(&x.to_string_lossy())).collect();
    known(&words.join(" "), &json!([said.code, steady(&said.out), steady(&said.err)]));
    said
}

fn digest(text: &str) -> String {
    use sha2::Digest;
    rom2rust::bytes::hex(&sha2::Sha256::digest(text))[..12].to_owned()
}

/// Fails when this is not the known answer. `what` is its name within the test. A long answer is kept as a short sum.
pub fn known(what: &str, new: &Value) {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    thread_local!(static SEEN: std::cell::RefCell<std::collections::HashMap<String, usize>> = Default::default());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let test = std::thread::current().name().expect("a thread needs the name of its test").replace("::", "-");
    assert_ne!(test, "main", "the known answers have the name of the test's thread: use more than one");
    let times = SEEN.with_borrow_mut(|x| { let n = x.entry(what.to_owned()).or_default(); *n += 1; *n });
    let what = if times > 1 { format!("{what} ({times})") } else { what.to_owned() };
    let text = new.to_string();
    let new = if text.len() > 6000 { json!(digest(&text)) } else { new.clone() };
    let file = repo().join("rust/tests/known").join(env!("CARGO_CRATE_NAME")).join(format!("{test}.json"));
    let mut all: serde_json::Map<String, Value> = std::fs::read(&file).map(|x| serde_json::from_slice(&x).unwrap()).unwrap_or_default();
    if std::env::var_os("ROM2RUST_SAVE").is_some() {
        all.insert(what, new);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, serde_json::to_string_pretty(&all).unwrap() + "\n").unwrap();
        return;
    }
    let old = all.get(&what).unwrap_or_else(|| panic!("{} has no answer for {what}", file.display()));
    if let Some(wrong) = differs(&what, &new, old) {
        let kept = std::env::temp_dir().join("rom2rust-other-answer.txt");
        std::fs::write(&kept, &text).unwrap();
        panic!("{wrong}\nThe whole answer: {}", kept.display());
    }
}

/// Without what is different on each PC and each time: folders, times and numbers of snapshots and processes, and RECORDER, which every repair raises.
pub fn steady(text: &str) -> String {
    use std::sync::LazyLock;
    static FOLDERS: LazyLock<Vec<(regex::Regex, &str)>> = LazyLock::new(|| {
        let way = |p: &Path| regex::escape(&p.to_string_lossy().replace('\\', "/")).replace('/', r"[\\/]+");
        let temp = [std::env::temp_dir(), rom2rust::common::resolve(&std::env::temp_dir()).unwrap()].map(|x| way(&x)).join("|");
        let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
        [(format!(r"(?i)(?:{temp})[\\/]*\.tmp\w{{6}}"), "TEMP"), (format!(r"(?i){}(?:[\\/]+output[\\/]+files[\\/]+[0-9a-f]{{12}})?", way(&repo())), "REPO"), (format!("(?i){}", way(&home)), "HOME")].map(|(a, b)| (regex::Regex::new(&a).unwrap(), b)).into()
    });
    static OTHER: LazyLock<Vec<(regex::Regex, &str)>> = LazyLock::new(|| {
        [(r"(?m)^\d\d-\d\d \d\d:\d\d +Only [\d.]+ GB of memory is free\. Waiting until other programs need less\.\n", ""), // that is about this PC, not about the command
            (r"(?m)^ +Only [\d.]+ GB of memory is free\. Ghidra waits for [\d.]+ GB\.\n", ""),
            (r"\d{4}-\d\d-\d\d[T ]\d\d:\d\d(:\d\d)?(\.\d+)?([+-]\d\d:\d\d)?", "TIME"), (r"(?m)^\d\d-\d\d \d\d:\d\d", "TIME"), (r"(?m)^[0-9a-f]{7}  TIME", "SNAPSHOT  TIME"), (r"count: \d+, size: [\d.]+", "count"),
            (r"rom2rust-\w+", "TEMP"), (r"(?m)^ +(Blocking waiting for|Locking) .*\n", ""), (r"thread 'main' \(\d+\)", "thread 'main' (N)"), (r"finished in [\d.]+s", "finished"), (r"\b[\d.]+ min\b", "N min"), (r"\b\d+ s\b", "N s"),
            (r"\b[\d.]+ hours\b", "N hours"), (r#""(at|seconds|pid|recorder)": ?[\d.e-]+"#, "\"$1\":N")].map(|(a, b)| (regex::Regex::new(a).unwrap(), b)).into()
    });
    FOLDERS.iter().chain(OTHER.iter()).fold(text.replace("\r\n", "\n"), |text, (find, put)| find.replace_all(&text, *put).into_owned())
}

/// Every file below the folder, with its content.
pub fn files(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let (mut found, mut left) = (vec![], vec![folder.to_path_buf()]);
    while let Some(next) = left.pop() {
        for entry in std::fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() { left.push(path) } else { found.push((path.strip_prefix(folder).unwrap().to_path_buf(), std::fs::read(&path).unwrap())) }
        }
    }
    found.sort();
    found
}

pub fn same_files(a: &Path, b: &Path) {
    let (a, b) = (files(a), files(b));
    assert_eq!(a.iter().map(|x| &x.0).collect::<Vec<_>>(), b.iter().map(|x| &x.0).collect::<Vec<_>>());
    for (x, y) in a.iter().zip(&b) {
        assert!(x.1 == y.1, "{} differs", x.0.display());
    }
}

/// Whether a program with this number still runs.
pub fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if h.is_null() {
            return false;
        }
        let runs = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
        CloseHandle(h);
        runs
    }
}

/// Waits until this is so, at most so many seconds.
pub fn soon(seconds: u64, mut so: impl FnMut() -> bool) -> bool {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    while std::time::Instant::now() < end {
        if so() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    so()
}

/// The process numbers in a file, one in each line. Empty until all `count` are there.
pub fn numbers(file: &Path, count: usize) -> Vec<u32> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let found: Vec<u32> = if text.ends_with('\n') { text.lines().filter_map(|x| x.trim().parse().ok()).collect() } else { vec![] };
    if found.len() >= count { found } else { vec![] }
}

pub fn end(pid: u32) {
    let _ = Command::new("taskkill").args(["/F", "/PID", &pid.to_string()]).output();
}

/// Says where two answers differ.
pub fn differs(at: &str, new: &Value, old: &Value) -> Option<String> {
    match (new, old) {
        (Value::Object(a), Value::Object(b)) => {
            if !a.keys().eq(b.keys()) {
                return Some(format!("{at}: names\n new {:?}\n old {:?}", a.keys().filter(|k| !b.contains_key(*k)).take(9).collect::<Vec<_>>(), b.keys().filter(|k| !a.contains_key(*k)).take(9).collect::<Vec<_>>()));
            }
            a.iter().find_map(|(k, v)| differs(&format!("{at}/{k}"), v, &b[k]))
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => a.iter().zip(b).enumerate().find_map(|(i, (a, b))| differs(&format!("{at}/{i}"), a, b)),
        (Value::String(a), Value::String(b)) if a != b && a.contains('\n') => a.lines().zip(b.lines()).find(|(a, b)| a != b).map(|(a, b)| format!("{at}\n new {a}\n old {b}")).or(Some(format!("{at}: length"))),
        _ => (new != old).then(|| format!("{at}\n new {}\n old {}", new.to_string().chars().take(1500).collect::<String>(), old.to_string().chars().take(1500).collect::<String>())),
    }
}

pub fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        if e.path().is_dir() { copy(&e.path(), &to.join(e.file_name())) } else { std::fs::copy(e.path(), to.join(e.file_name())).map(|_| ()).unwrap() }
    }
}

/// A project in a folder of its own. In a command, a word that starts with @ is a place in it.
pub struct Project {
    pub t: tempfile::TempDir,
    /// Whether everything that is said must be the known answer. Otherwise the test itself says what must be true.
    pub all_known: bool,
}

impl Project {
    pub fn new() -> Project {
        let project = Project { t: tempfile::tempdir().unwrap(), all_known: true };
        std::fs::create_dir_all(project.place()).unwrap();
        project
    }

    pub fn free() -> Project {
        Project { all_known: false, ..Project::new() }
    }

    pub fn place(&self) -> PathBuf {
        rom2rust::common::resolve(self.t.path()).unwrap().join("new").join("Game")
    }

    pub fn at(&self, file: &str) -> PathBuf {
        file.split('/').fold(self.place(), |p, x| p.join(x))
    }

    pub fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.at(file)).unwrap_or_default().replace("\r\n", "\n")
    }

    pub fn json(&self, file: &str) -> Value {
        serde_json::from_str(&self.read(file)).unwrap()
    }

    pub fn write(&self, file: &str, text: &str) {
        self.change(file, |_| text.to_owned());
    }

    pub fn change(&self, file: &str, f: impl Fn(String) -> String) {
        let file = self.place().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, f(std::fs::read_to_string(&file).unwrap_or_default())).unwrap();
    }

    pub fn crate_at(&self, name: &str) {
        assert!(Command::new("cargo").args(["new", "--lib", "--vcs", "none"]).arg(self.place().join(name)).output().unwrap().status.success());
    }

    /// Without times and places.
    pub fn plain(&self, text: &str) -> String {
        let place = self.place().to_str().unwrap().to_owned();
        steady(&text.replace(&place.replace('\\', "\\\\"), "PLACE").replace(&place, "PLACE").replace(&place.replace('\\', "/"), "PLACE"))
    }

    fn command(&self, folder: Option<&str>, words: &[&str], env: Env) -> Said {
        let args: Vec<std::ffi::OsString> = words.iter().map(|a| a.strip_prefix('@').map_or((*a).into(), |x| x.split('/').fold(self.place(), |p, x| p.join(x)).into())).collect();
        let args: Vec<&OsStr> = args.iter().map(|x| x.as_os_str()).collect();
        let mut c = exe();
        if let Some(folder) = folder {
            c.current_dir(self.place().join(folder));
        }
        let mut done = said(c, &args, env);
        (done.out, done.err) = (self.plain(&done.out), self.plain(&done.err));
        if self.all_known {
            known(&words.join(" "), &json!([done.code, done.out, done.err]));
        }
        done
    }

    /// It has to say what it is known to say.
    pub fn go(&self, args: &[&str]) -> Said {
        self.go_in(None, args)
    }

    /// Started in this folder of the project.
    pub fn go_in(&self, folder: Option<&str>, args: &[&str]) -> Said {
        self.command(folder, args, &[])
    }

    /// The same with a made-up model. Also gives the questions, which are known too.
    pub fn ask(&self, args: &[&str], answer: impl Fn(&Value, usize) -> String + Send + Sync + 'static) -> (Said, Vec<Value>) {
        let server = Server::new(answer);
        let said = self.command(None, args, &[("ROM2RUST_MODELS", server.address.as_ref())]);
        let asked: Vec<String> = server.asked.lock().unwrap().iter().map(|x| self.plain(&x.to_string())).collect();
        if self.all_known {
            known("questions", &asked.iter().map(|x| digest(x)).collect());
        }
        (said, asked.iter().map(|x| serde_json::from_str(x).unwrap()).collect())
    }

    /// The files are known, without what programs build.
    pub fn same_files(&self, folder: &str) {
        let odd = |p: &Path| p.components().any(|x| ["target", ".git", "flame", ".rom2rust-history"].iter().any(|o| x.as_os_str() == *o)) || p.extension().is_some_and(|x| ["dll", "exp", "lib", "obj", "pdb"].iter().any(|o| x == *o));
        known_files(&format!("files {folder}"), &self.place().join(folder), |p| !odd(p), |text| self.plain(text));
    }
}

/// The names of the files below a folder and what is in them, as known.
pub fn known_files(what: &str, folder: &Path, choose: impl Fn(&Path) -> bool, plain: impl Fn(&str) -> String) {
    let all: serde_json::Map<String, Value> = files(folder).into_iter().filter(|x| choose(&x.0)).map(|(name, data)| {
        let packed = ["console_base/gba", "game_base/src", "game_base"].iter().any(|x| name.file_name().and_then(|n| std::fs::read(repo().join(x).join(n)).ok()).is_some_and(|x| x == data));
        let mark = if packed { "a packed file as it is".into() } else { digest(&plain(&String::from_utf8_lossy(&data))) };
        (name.to_string_lossy().replace('\\', "/"), json!(mark))
    }).collect();
    let text = Value::Object(all.clone()).to_string();
    if text.len() < 6000 { known(what, &all.into()) } else { all.iter().collect::<Vec<_>>().chunks(100).for_each(|x| known(what, &x.iter().map(|(k, v)| format!("{k} {}", v.as_str().unwrap())).collect())) }
}

type Answer = Box<dyn Fn(&Value, usize) -> String + Send + Sync>;

/// A made-up model server. The answer comes from a function that gets the question and how many came before it.
pub struct Server {
    pub address: String,
    pub asked: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
}

impl Server {
    pub fn new(answer: impl Fn(&Value, usize) -> String + Send + Sync + 'static) -> Server {
        let (answer, asked): (Answer, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) = (Box::new(answer), Default::default());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (address, all) = (format!("http://{}", listener.local_addr().unwrap()), asked.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = serve(stream, &answer, &all);
            }
        });
        Server { address, asked }
    }
}

fn serve(mut stream: std::net::TcpStream, answer: &Answer, all: &std::sync::Mutex<Vec<Value>>) -> std::io::Result<()> {
    use std::io::{BufRead, Read, Write};
    let mut read = std::io::BufReader::new(stream.try_clone()?);
    let (mut head, mut length) = (String::new(), 0);
    read.read_line(&mut head)?;
    loop {
        let mut line = String::new();
        if read.read_line(&mut line)? < 3 {
            break;
        }
        if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
            length = n.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    read.read_exact(&mut body)?;
    let said = if head.starts_with("GET") {
        let models = ["Quick", "Slow"].map(|x| json!({"id": x, "status": {"value": "loaded", "args": []}}));
        json!({"data": models})
    } else {
        let question: Value = serde_json::from_slice(&body).unwrap();
        let before = { let mut all = all.lock().unwrap(); all.push(question.clone()); all.len() - 1 };
        let text = answer(&question, before);
        let cut = text.strip_suffix("CUT OFF"); // as if it had reached the limit
        json!({"choices": [{"message": {"content": cut.unwrap_or(&text)}, "finish_reason": if cut.is_some() { "length" } else { "stop" }}]})
    };
    let said = said.to_string();
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{said}", said.len())
}

/// What the program asked.
pub fn question(q: &Value) -> &str {
    q["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap()
}
