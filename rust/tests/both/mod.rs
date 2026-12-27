//! Runs a command with the Rust version and with the Python version, and compares what they say and write.
#![allow(dead_code)]
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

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
    let mut c = Command::new(env!("CARGO_BIN_EXE_rom2rust"));
    c.env_remove("ROM2RUST_PYTHON").env("ROM2RUST_TRACE", "1");
    c
}

fn said(mut c: Command, args: &[&OsStr], env: Env) -> Said {
    let done = c.args(args).envs(env.iter().copied()).stdin(Stdio::null()).output().unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap().replace("\r\n", "\n");
    Said { code: done.status.code().unwrap() as u32, out: text(done.stdout), err: text(done.stderr) }
}

pub fn rust(args: &[&OsStr], env: Env) -> Said {
    said(exe(), args, env)
}

fn python_exe() -> Command {
    let mut c = Command::new("python");
    c.args(["-I", "-X", "utf8"]).arg(repo().join("rom2rust.py"));
    c
}

pub fn python(args: &[&OsStr], env: Env) -> Said {
    said(python_exe(), args, env)
}

/// Both say the same, and the Rust version did the work itself.
pub fn same(args: &[&OsStr], env: Env) -> Said {
    let (new, old) = (rust(args, env), python(args, env));
    assert!(!new.err.contains("passed on"), "{args:?} was passed on to Python");
    assert_eq!(new, old, "{args:?}: Rust is left, Python is right");
    new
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

/// The same project twice, one for each version. In a command, a word that starts with @ is a place in it.
pub struct Pair {
    pub t: tempfile::TempDir,
}

impl Pair {
    pub fn new() -> Pair {
        let pair = Pair { t: tempfile::tempdir().unwrap() };
        ["new", "old"].iter().for_each(|w| std::fs::create_dir_all(pair.place(w)).unwrap());
        pair
    }

    pub fn place(&self, which: &str) -> PathBuf {
        rom2rust::common::resolve(self.t.path()).unwrap().join(which).join("Game")
    }

    /// The place of the Rust version.
    pub fn at(&self, file: &str) -> PathBuf {
        file.split('/').fold(self.place("new"), |p, x| p.join(x))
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
        for which in ["new", "old"] {
            let file = self.place(which).join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, f(std::fs::read_to_string(&file).unwrap_or_default())).unwrap();
        }
    }

    pub fn crate_at(&self, name: &str) {
        for which in ["new", "old"] {
            assert!(Command::new("cargo").args(["new", "--lib", "--vcs", "none"]).arg(self.place(which).join(name)).output().unwrap().status.success());
        }
    }

    /// Without times, places and snapshot numbers.
    pub fn plain(&self, text: &str, which: &str) -> String {
        let place = self.place(which).to_str().unwrap().to_owned();
        let mut text = text.replace("\r\n", "\n").replace(&place.replace('\\', "\\\\"), "PLACE").replace(&place, "PLACE").replace(&place.replace('\\', "/"), "PLACE");
        for (find, put) in [(r"\d{4}-\d\d-\d\d[T ]\d\d:\d\d(:\d\d)?(\.\d+)?([+-]\d\d:\d\d)?", "TIME"), (r"(?m)^\d\d-\d\d \d\d:\d\d", "TIME"), (r"(?m)^[0-9a-f]{7}  TIME", "SNAPSHOT  TIME"), (r"count: \d+, size: [\d.]+", "count"),
            (r"rom2rust-\w+", "TEMP"), (r"(?m)^(TIME +)(?:Value|Runtime|Key|OS)Error: ", "$1"), (r"(?m)^ +(Blocking waiting for|Locking) .*\n", ""), (r"(`?)(?:rust/src/events\.rs(`?) in the pipeline|pipeline/events\.py(`?))", "EVENTS"), (r"(?m)^# Test of the whole program, .*", "# TEST"), (r"thread 'main' \(\d+\)", "thread 'main' (N)"), (r"finished in [\d.]+s", "finished"), (r"\b[\d.]+ min\b", "N min"), (r"\b\d+ s\b", "N s"), (r"\b[\d.]+ hours\b", "N hours"), (r#""(at|seconds|pid)": ?[\d.e-]+"#, "\"$1\":N")] {
            text = regex::Regex::new(find).unwrap().replace_all(&text, put).into_owned();
        }
        // Python writes these lines in another order each time.
        let odd = |x: &&str| x.starts_with("// The console's memory at");
        let mut sorted: Vec<String> = text.lines().filter(odd).map(str::to_owned).collect();
        sorted.sort();
        if sorted.len() > 1 {
            let mut next = sorted.iter();
            text = text.split('\n').map(|x| if odd(&x) { next.next().unwrap().as_str() } else { x }).collect::<Vec<_>>().join("\n");
        }
        text
    }

    fn command(&self, which: &str, folder: Option<&str>, args: &[&str], env: Env) -> Said {
        let args: Vec<std::ffi::OsString> = args.iter().map(|a| a.strip_prefix('@').map_or((*a).into(), |x| x.split('/').fold(self.place(which), |p, x| p.join(x)).into())).collect();
        let args: Vec<&OsStr> = args.iter().map(|x| x.as_os_str()).collect();
        let mut c = if which == "new" { exe() } else { python_exe() };
        if let Some(folder) = folder {
            c.current_dir(self.place(which).join(folder));
        }
        let mut done = said(c, &args, env);
        assert!(!done.err.contains("passed on"), "{args:?} was passed on to Python");
        (done.out, done.err) = (self.plain(&done.out, which), self.plain(&done.err, which));
        done
    }

    /// Both versions at the same moment. They have to say the same.
    pub fn go(&self, args: &[&str]) -> Said {
        self.go_in(None, args)
    }

    /// Started in this folder of the project.
    pub fn go_in(&self, folder: Option<&str>, args: &[&str]) -> Said {
        let (new, old) = std::thread::scope(|s| {
            let old = s.spawn(|| self.command("old", folder, args, &[]));
            (self.command("new", folder, args, &[]), old.join().unwrap())
        });
        assert_eq!(new, old, "{args:?}: Rust is left, Python is right");
        new
    }

    /// The same, one after the other, each with a made-up model of its own. Also gives the questions, which have to be the same.
    pub fn ask(&self, args: &[&str], answer: impl Fn(&Value, usize) -> String + Send + Sync + Copy + 'static) -> (Said, Vec<Value>) {
        let [new, old] = ["new", "old"].map(|which| {
            let server = Server::new(answer);
            let said = self.command(which, None, args, &[("ROM2RUST_MODELS", server.address.as_ref())]);
            let asked = server.asked.lock().unwrap().iter().map(|x| self.plain(&x.to_string(), which)).collect::<Vec<_>>();
            (said, asked)
        });
        assert_eq!(new.0, old.0, "{args:?}: Rust is left, Python is right");
        assert_eq!(new.1.len(), old.1.len(), "another number of questions");
        for (a, b) in new.1.iter().zip(&old.1) {
            assert!(a == b, "another question:\n new {a}\n old {b}");
        }
        (new.0, new.1.iter().map(|x| serde_json::from_str(x).unwrap()).collect())
    }

    /// The same files with the same text, without what programs build.
    pub fn same_files(&self, folder: &str) {
        let all = |which: &str| -> Vec<(PathBuf, Vec<u8>)> {
            let odd = |p: &Path| p.components().any(|x| ["target", ".git", "flame", ".rom2rust-history"].iter().any(|o| x.as_os_str() == *o)) || p.extension().is_some_and(|x| ["dll", "exp", "lib", "obj", "pdb"].iter().any(|o| x == *o));
            files(&self.place(which).join(folder)).into_iter().filter(|x| !odd(&x.0)).collect()
        };
        let (new, old) = (all("new"), all("old"));
        assert_eq!(new.iter().map(|x| &x.0).collect::<Vec<_>>(), old.iter().map(|x| &x.0).collect::<Vec<_>>());
        for (a, b) in new.iter().zip(&old).filter(|(a, b)| a.1 != b.1) {
            let [x, y] = [(a, "new"), (b, "old")].map(|(x, w)| self.plain(&String::from_utf8_lossy(&x.1), w));
            let other = x.lines().zip(y.lines()).find(|(p, q)| p != q);
            assert!(x == y, "{} differs:\n{other:?}", a.0.display());
        }
    }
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
        let models = ["Quick", "Slow"].map(|x| serde_json::json!({"id": x, "status": {"value": "loaded", "args": []}}));
        serde_json::json!({"data": models})
    } else {
        let question: Value = serde_json::from_slice(&body).unwrap();
        let before = { let mut all = all.lock().unwrap(); all.push(question.clone()); all.len() - 1 };
        let text = answer(&question, before);
        let cut = text.strip_suffix("CUT OFF"); // as if it had reached the limit
        serde_json::json!({"choices": [{"message": {"content": cut.unwrap_or(&text)}, "finish_reason": if cut.is_some() { "length" } else { "stop" }}]})
    };
    let said = said.to_string();
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{said}", said.len())
}

/// What the program asked.
pub fn question(q: &Value) -> &str {
    q["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap()
}
